//! Lets one song take the place of others that are the same.

use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::models::Song;
use super::repository;
use crate::api::StreamersMap;
use crate::errors::{AppError, DbResult};
use crate::scheduling::service::ProgressMerge;
use crate::songs::handlers::resolve_audio_path;

#[derive(Debug)]
pub(super) struct Merged {
    /// Their rows are gone, their files are not.
    pub removed: Vec<Song>,
    /// Stations whose queue or library changed.
    pub stations: Vec<Uuid>,
}

/// Points everything that names one of `remove` to `keep` and deletes their
/// rows, in one transaction. The caller deletes the files and syncs the
/// stations.
pub(super) async fn merge_songs(
    db: &PgPool,
    streamers: &StreamersMap,
    music_dir: &str,
    keep: Uuid,
    remove: &[Uuid],
) -> Result<Merged, AppError> {
    let mut remove = remove.to_vec();
    remove.sort_unstable();
    remove.dedup();
    if remove.is_empty() || remove.contains(&keep) {
        return Err(AppError::bad_request("Name one song to keep and others to remove".into()));
    }
    let mut group = remove.clone();
    group.push(keep);

    // Before anything is locked, because a disk can be slow. The scanner may
    // not know yet that the file is gone, and then the others are the only
    // copies.
    let (kept, removed) = load(db, keep, &group).await?;
    let has_only_copies = !have_file(music_dir, &kept).await && have_file(music_dir, &removed).await;

    let mut tx = db.begin().await.db_error("failed to begin merging songs")?;
    repository::lock_for_removal(&mut tx, &group).await?;
    let (kept, removed) = load(&mut *tx, keep, &group).await?;
    if kept.len() + removed.len() != group.len() {
        return Err(AppError::not_found("Song not found".into()));
    }
    let is_playable = |song: &Song| song.missing_since.is_none();
    if !kept.iter().any(is_playable) && removed.iter().any(is_playable) {
        return Err(file_missing());
    }
    if is_loaded(streamers, &remove) || is_on_air(&mut tx, &remove).await? {
        return Err(AppError::conflict("A song to remove is on air".into()).with_code("SONG_ON_AIR"));
    }
    if has_only_copies {
        return Err(file_missing());
    }

    let progress = ProgressMerge::load(&mut tx, keep, &remove).await?;
    let mut stations = move_queue(&mut tx, keep, &remove).await?;
    stations.extend(move_places(&mut tx, "station_songs", "station_id", keep, &group).await?);
    stations.sort_unstable();
    stations.dedup();
    move_places(&mut tx, "playlist_songs", "playlist_id", keep, &group).await?;
    move_records(&mut tx, keep, &remove).await?;
    crate::demo::merge_songs(&mut tx, keep, &remove).await?;
    progress.save(&mut tx).await?;
    sqlx::query("DELETE FROM songs WHERE id = ANY($1)")
        .bind(&remove)
        .execute(&mut *tx)
        .await
        .db_error("failed to delete merged songs")?;
    tx.commit().await.db_error("failed to commit merged songs")?;
    Ok(Merged { removed, stations })
}

/// The song to keep and the others, without those that do not exist.
async fn load(db: impl PgExecutor<'_>, keep: Uuid, group: &[Uuid]) -> Result<(Vec<Song>, Vec<Song>), AppError> {
    let songs: Vec<Song> = sqlx::query_as("SELECT * FROM songs WHERE id = ANY($1)")
        .bind(group)
        .fetch_all(db)
        .await
        .db_error("failed to load songs to merge")?;
    Ok(songs.into_iter().partition(|song| song.id == keep))
}

fn file_missing() -> AppError {
    AppError::conflict("The file of the song to keep is missing".into()).with_code("SONG_FILE_MISSING")
}

/// Whether the file of any of the songs is on the disk.
async fn have_file(music_dir: &str, songs: &[Song]) -> bool {
    for song in songs {
        let file = tokio::fs::metadata(resolve_audio_path(music_dir, &song.file_path)).await;
        if file.is_ok_and(|file| file.is_file()) {
            return true;
        }
    }
    false
}

/// The stored cursor may be behind what a station plays.
fn is_loaded(streamers: &StreamersMap, songs: &[Uuid]) -> bool {
    let streamers = streamers.lock().unwrap_or_else(|error| error.into_inner());
    streamers.values().any(|streamer| {
        let current = streamer.current_song_info().filter(|_| streamer.live_status().is_none());
        current.is_some_and(|item| item.kind.is_song() && songs.contains(&item.song_id))
    })
}

/// Also the song a paused station goes on with. While a DJ is on air the
/// current song has not started.
async fn is_on_air(conn: &mut PgConnection, songs: &[Uuid]) -> Result<bool, AppError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM play_history WHERE ended_at IS NULL AND song_id = ANY($1))
             OR EXISTS (SELECT 1 FROM stations st JOIN station_queue sq ON sq.id = st.current_queue_item_id
                        WHERE st.is_started AND sq.song_id = ANY($1)
                          AND NOT EXISTS (SELECT 1 FROM play_history h
                                          WHERE h.station_id = st.id AND h.ended_at IS NULL AND h.kind = 'live'))",
    )
    .bind(songs)
    .fetch_one(conn)
    .await
    .db_error("failed to check what is on air")
}

async fn move_queue(conn: &mut PgConnection, keep: Uuid, remove: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar("UPDATE station_queue SET song_id = $1 WHERE song_id = ANY($2) RETURNING station_id")
        .bind(keep)
        .bind(remove)
        .fetch_all(conn)
        .await
        .db_error("failed to move queued songs")
}

/// For tables that have a song once per `owner`: the first place of the group
/// goes to the kept song, the others are given up. Returns the owners that had
/// one of the removed songs.
async fn move_places(conn: &mut PgConnection, table: &str, owner: &str, keep: Uuid, group: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
    let owners = sqlx::query_scalar(&format!(
        "SELECT DISTINCT {owner} FROM {table} WHERE song_id = ANY($2) AND song_id <> $1"
    ))
    .bind(keep)
    .bind(group)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to find the places of merged songs")?;
    sqlx::query(&format!(
        "DELETE FROM {table} WHERE id IN (
             SELECT id FROM (SELECT id, ROW_NUMBER() OVER (PARTITION BY {owner} ORDER BY position, song_id <> $1, id) AS place
                             FROM {table} WHERE song_id = ANY($2)) placed
             WHERE place > 1)"
    ))
    .bind(keep)
    .bind(group)
    .execute(&mut *conn)
    .await
    .db_error("failed to give up places of merged songs")?;
    sqlx::query(&format!(
        "UPDATE {table} SET song_id = $1 WHERE song_id = ANY($2) AND song_id <> $1"
    ))
    .bind(keep)
    .bind(group)
    .execute(conn)
    .await
    .db_error("failed to move the places of merged songs")?;
    Ok(owners)
}

/// Everything that only remembers songs.
async fn move_records(conn: &mut PgConnection, keep: Uuid, remove: &[Uuid]) -> Result<(), AppError> {
    for statement in [
        "UPDATE play_history SET song_id = $1 WHERE song_id = ANY($2)",
        "UPDATE broadcast_tracks SET song_id = $1 WHERE song_id = ANY($2)",
        // Other copies on the disk stay known to the scanner.
        "UPDATE library_files SET song_id = $1 WHERE song_id = ANY($2)",
        "INSERT INTO duplicate_dismissals (dismissal_id, song_id)
         SELECT dismissal_id, $1 FROM duplicate_dismissals WHERE song_id = ANY($2) ON CONFLICT DO NOTHING",
    ] {
        sqlx::query(statement)
            .bind(keep)
            .bind(remove)
            .execute(&mut *conn)
            .await
            .db_error("failed to move the records of merged songs")?;
    }
    for statement in [
        "DELETE FROM duplicate_dismissals WHERE song_id = ANY($1)",
        // Read from the files again when somebody looks.
        "DELETE FROM folder_cover_cache WHERE covers && $1",
    ] {
        sqlx::query(statement)
            .bind(remove)
            .execute(&mut *conn)
            .await
            .db_error("failed to remove the records of merged songs")?;
    }
    for song in remove {
        sqlx::query(
            "UPDATE upload_jobs
             SET song_ids = replace(song_ids::text, $2, $1)::jsonb, duplicates = replace(duplicates::text, $2, $1)::jsonb
             WHERE song_ids @> to_jsonb($2::text) OR duplicates @> jsonb_build_array(jsonb_build_object('song_id', $2::text))",
        )
        .bind(keep.to_string())
        .bind(song.to_string())
        .execute(&mut *conn)
        .await
        .db_error("failed to move the uploads of merged songs")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{json, Value};
    use sqlx::Executor;

    use super::*;
    use crate::test_db::run_with_test_db;

    const STATION: Uuid = Uuid::from_u128(0x51);
    /// A chart as well as a source of AutoDJ.
    const PLAYLIST: Uuid = Uuid::from_u128(0x52);
    const KEEP: Uuid = Uuid::from_u128(0xa0);
    const COPY: Uuid = Uuid::from_u128(0xa1);
    const SECOND_COPY: Uuid = Uuid::from_u128(0xa2);
    const FIRST: Uuid = Uuid::from_u128(0xb1);
    const OTHER: Uuid = Uuid::from_u128(0xb2);
    const LAST: Uuid = Uuid::from_u128(0xb3);

    async fn run(db: &PgPool, sql: String) {
        db.execute(sql.as_str()).await.unwrap_or_else(|error| panic!("{error}: {sql}"));
    }

    /// A started station, an empty playlist and all songs.
    async fn prepare(db: &PgPool) {
        run(
            db,
            format!(
                "INSERT INTO users (id, username, password_hash) VALUES ('{STATION}', 'owner', 'x');
                 INSERT INTO stations (id, name, slug, created_by, is_started) VALUES ('{STATION}', 'Radio', 'radio', '{STATION}', true);
                 INSERT INTO playlists (id, name, created_by) VALUES ('{PLAYLIST}', 'Chart', '{STATION}');"
            ),
        )
        .await;
        for song in [KEEP, COPY, SECOND_COPY, FIRST, OTHER, LAST] {
            run(
                db,
                format!(
                    "INSERT INTO songs (id, title, artist, file_path) VALUES ('{song}', 'Title', 'Artist', '{}.mp3')",
                    song.as_u128()
                ),
            )
            .await;
        }
    }

    async fn fill(db: &PgPool, table: &str, owner: (&str, Uuid), songs: &[Uuid]) {
        for (position, song) in songs.iter().enumerate() {
            run(
                db,
                format!(
                    "INSERT INTO {table} ({}, song_id, position) VALUES ('{}', '{song}', {position})",
                    owner.0, owner.1
                ),
            )
            .await;
        }
    }

    async fn songs_of(db: &PgPool, table: &str) -> Vec<Uuid> {
        sqlx::query_scalar(&format!("SELECT song_id FROM {table} ORDER BY position"))
            .fetch_all(db)
            .await
            .unwrap()
    }

    async fn merge(db: &PgPool, remove: &[Uuid]) -> Result<Merged, AppError> {
        merge_songs(db, &StreamersMap::default(), "/nowhere", KEEP, remove).await
    }

    /// All tables that name the song anywhere, also inside of JSON.
    async fn mentions(db: &PgPool, song: Uuid) -> BTreeSet<String> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
        )
        .fetch_all(db)
        .await
        .unwrap();
        let mut found = BTreeSet::new();
        for table in tables {
            let named: bool = sqlx::query_scalar(&format!(
                "SELECT EXISTS (SELECT 1 FROM \"{table}\" t WHERE strpos(t::text, $1) > 0)"
            ))
            .bind(song.to_string())
            .fetch_one(db)
            .await
            .unwrap();
            if named {
                found.insert(table);
            }
        }
        found
    }

    #[tokio::test]
    async fn nothing_names_a_merged_song_any_more() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            prepare(db).await;
            let owner = ("station_id", STATION);
            fill(db, "station_songs", owner, &[COPY, FIRST, SECOND_COPY]).await;
            fill(db, "station_queue", owner, &[FIRST, SECOND_COPY, COPY, SECOND_COPY]).await;
            fill(db, "playlist_songs", ("playlist_id", PLAYLIST), &[FIRST, COPY, SECOND_COPY]).await;
            let undo = json!({"run": null, "undo": [
                {"state": "shuffle", "source": "station_library", "song_id": COPY, "cycle": null},
                {"state": "sequence", "source": "station_library", "mode": "sequential", "last": [SECOND_COPY, 2]},
                {"state": "chart", "playlist_id": PLAYLIST, "last": ["auto_fill", COPY, 1]},
            ]});
            let refused = json!([{"song_id": COPY, "title": "Title", "artist": "", "file_path": "x.mp3"}]);
            let seed = json!({"songs": [{"id": COPY}, {"id": SECOND_COPY}], "playlist_songs": [{"playlist_id": PLAYLIST, "song_id": SECOND_COPY}]});
            for (path, song) in [("1.mp3", COPY), ("2.mp3", SECOND_COPY)] {
                run(
                    db,
                    format!(
                        "INSERT INTO play_history (station_id, kind, song_id, title, ended_at) VALUES ('{STATION}', 'song', '{song}', 'T', NOW());
                         INSERT INTO library_files (path, song_id) VALUES ('{path}', '{song}');
                         INSERT INTO station_shuffle_played (station_id, source_key, song_id, cycle) VALUES ('{STATION}', 'global_library', '{song}', 1);
                         INSERT INTO duplicate_dismissals (dismissal_id, song_id) VALUES ('{STATION}', '{song}');
                         INSERT INTO upload_jobs (user_id, song_ids, duplicates) VALUES ('{STATION}', '[\"{FIRST}\", \"{song}\"]', '{refused}');
                         INSERT INTO folder_cover_cache (folder_path, signature, covers) VALUES ('{path}', 's', ARRAY['{FIRST}', '{song}']::uuid[]);"
                    ),
                )
                .await;
            }
            run(
                db,
                format!(
                    "UPDATE station_queue SET auto_pick = '{undo}' WHERE song_id = '{FIRST}';
                     INSERT INTO station_chart_progress (station_id, playlist_id, run_key, last_song_id, last_position)
                         VALUES ('{STATION}', '{PLAYLIST}', 'auto_fill', '{COPY}', 1);
                     INSERT INTO station_sequence_progress (station_id, source_key, mode, last_song_id, last_index)
                         VALUES ('{STATION}', 'global_library', 'sequential', '{COPY}', 1), ('{STATION}', 'global_library', 'reverse', '{SECOND_COPY}', 1);
                     INSERT INTO demo_sandboxes (user_id, generation, seed, ready) VALUES ('{STATION}', '{STATION}', '{seed}', true);"
                ),
            )
            .await;

            run(
                db,
                format!(
                    "INSERT INTO live_broadcasts (id, station_id, streamer_name) VALUES ('{STATION}', '{STATION}', 'DJ');
                     INSERT INTO broadcast_tracks (broadcast_id, song_id, title, started_at)
                         VALUES ('{STATION}', '{COPY}', 'T', NOW()), ('{STATION}', '{SECOND_COPY}', 'T', NOW());"
                ),
            )
            .await;

            let known: BTreeSet<String> = [
                "broadcast_tracks",
                "demo_sandboxes",
                "duplicate_dismissals",
                "folder_cover_cache",
                "library_files",
                "play_history",
                "playlist_songs",
                "songs",
                "station_chart_progress",
                "station_queue",
                "station_sequence_progress",
                "station_shuffle_played",
                "station_songs",
                "upload_jobs",
            ]
            .map(str::to_owned)
            .into();
            assert_eq!(mentions(db, COPY).await, known);
            // A new table that refers to songs has to be merged, too.
            let referring: Vec<String> = sqlx::query_scalar(
                "SELECT conrelid::regclass::text FROM pg_constraint WHERE contype = 'f' AND confrelid = 'songs'::regclass",
            )
            .fetch_all(db)
            .await
            .unwrap();
            for table in &referring {
                assert!(known.contains(table), "merge_songs does not know {table}");
            }

            let merged = merge(db, &[COPY, SECOND_COPY, COPY]).await.unwrap();
            assert_eq!(merged.removed.len(), 2);
            assert_eq!(merged.stations, [STATION]);
            for song in [COPY, SECOND_COPY] {
                assert_eq!(mentions(db, song).await, BTreeSet::new());
            }
            // Moved, not deleted, except for what is read again when needed.
            let mut expected = known;
            expected.remove("folder_cover_cache");
            assert_eq!(mentions(db, KEEP).await, expected);
            assert_eq!(songs_of(db, "station_queue").await, [FIRST, KEEP, KEEP, KEEP]);
            let plays: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM play_history WHERE song_id = $1")
                .bind(KEEP)
                .fetch_one(db)
                .await
                .unwrap();
            assert_eq!(plays, 2);
        })
        .await;
    }

    #[tokio::test]
    async fn a_playlist_with_both_keeps_the_first_place_and_autodj_goes_on_behind_the_second() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            prepare(db).await;
            fill(db, "playlist_songs", ("playlist_id", PLAYLIST), &[COPY, FIRST, OTHER, KEEP, LAST]).await;
            fill(db, "station_songs", ("station_id", STATION), &[FIRST, KEEP, COPY]).await;
            fill(db, "station_queue", ("station_id", STATION), &[LAST]).await;
            let source = format!("playlist:{PLAYLIST}");
            let undo = json!({"run": "slot", "rotation": true, "undo": [
                {"state": "sequence", "source": source, "mode": "sequential", "last": [KEEP, 3]},
                {"state": "chart", "playlist_id": PLAYLIST, "last": ["auto_fill", KEEP, 3]},
                {"state": "chart", "playlist_id": PLAYLIST, "last": ["auto_fill", COPY, 0]},
            ]});
            run(
                db,
                format!(
                    "UPDATE station_queue SET auto_pick = '{undo}';
                     INSERT INTO station_chart_progress (station_id, playlist_id, run_key, last_song_id, last_position)
                         VALUES ('{STATION}', '{PLAYLIST}', 'auto_fill', '{KEEP}', 3);
                     INSERT INTO station_sequence_progress (station_id, source_key, mode, last_song_id, last_index)
                         VALUES ('{STATION}', '{source}', 'sequential', '{KEEP}', 3), ('{STATION}', '{source}', 'reverse', '{KEEP}', 3),
                                ('{STATION}', 'station_library', 'sequential', '{COPY}', 2);
                     INSERT INTO station_shuffle_played (station_id, source_key, song_id, cycle)
                         VALUES ('{STATION}', '{source}', '{KEEP}', 2), ('{STATION}', '{source}', '{COPY}', 3);"
                ),
            )
            .await;

            merge(db, &[COPY]).await.unwrap();
            assert_eq!(songs_of(db, "playlist_songs").await, [KEEP, FIRST, OTHER, LAST]);
            assert_eq!(songs_of(db, "station_songs").await, [FIRST, KEEP]);

            // LAST comes next, as before, and not FIRST again.
            let chart: (Option<Uuid>, i32) = sqlx::query_as("SELECT last_song_id, last_position FROM station_chart_progress")
                .fetch_one(db)
                .await
                .unwrap();
            assert_eq!(chart, (None, 3));
            let places: Vec<(String, String, Uuid, i32)> = sqlx::query_as(
                "SELECT source_key, mode, last_song_id, last_index FROM station_sequence_progress ORDER BY source_key, mode",
            )
            .fetch_all(db)
            .await
            .unwrap();
            assert_eq!(
                places,
                [
                    // Backwards OTHER comes next.
                    (source.clone(), "reverse".into(), LAST, 3),
                    (source.clone(), "sequential".into(), OTHER, 2),
                    // The library starts over.
                    ("station_library".into(), "sequential".into(), KEEP, 1),
                ]
            );
            let pick: Value = sqlx::query_scalar("SELECT auto_pick FROM station_queue")
                .fetch_one(db)
                .await
                .unwrap();
            assert_eq!((&pick["run"], &pick["rotation"]), (&json!("slot"), &json!(true)));
            assert_eq!(pick["undo"][0]["last"], json!([OTHER, 2]));
            assert_eq!(pick["undo"][1]["last"], json!(["auto_fill", null, 3]));
            assert_eq!(pick["undo"][2]["last"], json!(["auto_fill", KEEP, 0]));
            let cycles: Vec<(Uuid, i32)> = sqlx::query_as("SELECT song_id, cycle FROM station_shuffle_played")
                .fetch_all(db)
                .await
                .unwrap();
            assert_eq!(cycles, [(KEEP, 3)]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_song_on_air_is_not_removed() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            prepare(db).await;
            fill(db, "station_queue", ("station_id", STATION), &[COPY, OTHER]).await;
            let refused = async |reason: &str| {
                let error = merge(db, &[SECOND_COPY, COPY]).await.expect_err(reason);
                assert_eq!((error.code(), error.status().as_u16()), ("SONG_ON_AIR", 409), "{reason}");
                assert_eq!(
                    mentions(db, SECOND_COPY).await,
                    BTreeSet::from(["songs".to_owned()]),
                    "nothing may change"
                );
            };
            run(
                db,
                "UPDATE stations SET current_queue_item_id = (SELECT id FROM station_queue WHERE position = 0)".into(),
            )
            .await;
            refused("it is the current song of a started station").await;

            run(
                db,
                format!(
                    "UPDATE stations SET is_started = false;
                     INSERT INTO play_history (station_id, kind, song_id, title) VALUES ('{STATION}', 'song', '{COPY}', 'Title');"
                ),
            )
            .await;
            refused("listeners hear it").await;

            // A DJ is on air, and the current song waits.
            run(
                db,
                format!(
                    "UPDATE play_history SET ended_at = NOW();
                     UPDATE stations SET is_started = true;
                     INSERT INTO play_history (station_id, kind, title) VALUES ('{STATION}', 'live', 'Show');"
                ),
            )
            .await;
            merge(db, &[SECOND_COPY, COPY]).await.unwrap();
            assert_eq!(songs_of(db, "station_queue").await, [KEEP, OTHER]);
        })
        .await;
    }

    #[tokio::test]
    async fn only_a_song_that_can_be_played_is_kept() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            prepare(db).await;
            assert_eq!(merge(db, &[]).await.unwrap_err().code(), "BAD_REQUEST");
            assert_eq!(merge(db, &[COPY, KEEP]).await.unwrap_err().code(), "BAD_REQUEST");
            assert_eq!(merge(db, &[COPY, Uuid::nil()]).await.unwrap_err().code(), "NOT_FOUND");
            run(db, format!("UPDATE songs SET missing_since = NOW() WHERE id = '{KEEP}'")).await;
            assert_eq!(merge(db, &[COPY]).await.unwrap_err().code(), "SONG_FILE_MISSING");
            assert_eq!(mentions(db, COPY).await.len(), 1);
            run(db, format!("UPDATE songs SET missing_since = NOW() WHERE id = '{COPY}'")).await;
            merge(db, &[COPY]).await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn a_song_in_use_is_not_merged() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            prepare(db).await;
            fill(db, "station_queue", ("station_id", STATION), &[COPY]).await;
            let pool = crate::db::impatient(db).await;

            let mut import = db.begin().await.unwrap();
            sqlx::query("SELECT id FROM songs WHERE id = $1 FOR KEY SHARE")
                .bind(KEEP)
                .execute(&mut *import)
                .await
                .unwrap();
            let refused = tokio::time::timeout(std::time::Duration::from_secs(5), merge(&pool, &[COPY]));
            let error = refused.await.expect("it waits for the import").unwrap_err();
            assert_eq!(error.code(), "CONFLICT");
            assert_eq!(songs_of(db, "station_queue").await, [COPY]);
            assert_eq!(
                mentions(db, COPY).await,
                BTreeSet::from(["songs".to_owned(), "station_queue".to_owned()])
            );

            import.rollback().await.unwrap();
            merge(&pool, &[COPY]).await.unwrap();
            assert_eq!(songs_of(db, "station_queue").await, [KEEP]);
            pool.close().await;
        })
        .await;
    }
}
